& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'

    [Net.ServicePointManager]::SecurityProtocol = `
        [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $repo = 'jarpex/free-llm-rating'
    $binName = 'free-llm-rating.exe'

    $arch = $null
    try {
        $osArch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
        $arch = $osArch.ToLowerInvariant()
    } catch {
        $rawArch = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
        $arch = $rawArch.ToLowerInvariant()
    }

    $asset = switch ($arch) {
        'x64' { 'free-llm-rating-windows-amd64.zip' }
        'amd64' { 'free-llm-rating-windows-amd64.zip' }
        'x86' { 'free-llm-rating-windows-i686.zip' }
        'arm64' { 'free-llm-rating-windows-arm64.zip' }
        default { throw "Unsupported Windows architecture: $arch" }
    }

    if ($env:FREE_LLM_RATING_VERSION) {
        $version = $env:FREE_LLM_RATING_VERSION.Trim().TrimStart('v')
        $baseUrl = "https://github.com/$repo/releases/download/v$version"
    } else {
        $baseUrl = "https://github.com/$repo/releases/latest/download"
    }

    $installDir = if ($env:FREE_LLM_RATING_INSTALL_DIR) {
        $env:FREE_LLM_RATING_INSTALL_DIR
    } else {
        Join-Path $env:LOCALAPPDATA 'Programs\free-llm-rating'
    }
    $installDir = $installDir.TrimEnd('\')

    $tempDir = Join-Path ([IO.Path]::GetTempPath()) ("free-llm-rating-" + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $tempDir -Force | Out-Null

    try {
        $zipPath = Join-Path $tempDir $asset
        $zipUrl = "$baseUrl/$asset"
        Write-Host "Downloading $zipUrl ..."
        Invoke-WebRequest -Uri $zipUrl -OutFile $zipPath -UseBasicParsing

        $checksumsPath = Join-Path $tempDir 'checksums.txt'
        $hasChecksums = $false
        try {
            Invoke-WebRequest -Uri "$baseUrl/checksums.txt" -OutFile $checksumsPath -UseBasicParsing
            $hasChecksums = $true
        } catch {
            Write-Warning 'checksums.txt not found; skipping SHA-256 verification.'
        }

        if ($hasChecksums) {
            $pattern = "^([0-9a-fA-F]{64})\s+\*?$([regex]::Escape($asset))$"
            $matchLine = Get-Content -Path $checksumsPath | Where-Object { $_ -match $pattern } | Select-Object -First 1
            if (-not $matchLine) {
                throw "SHA-256 entry for $asset not found in checksums.txt."
            }
            $expected = ([regex]::Match($matchLine, $pattern)).Groups[1].Value.ToLowerInvariant()
            $actual = (Get-FileHash -Algorithm SHA256 -Path $zipPath).Hash.ToLowerInvariant()
            if ($actual -ne $expected) {
                throw "SHA-256 mismatch for ${asset}: expected $expected, got $actual."
            }
        }

        $extractDir = Join-Path $tempDir 'extracted'
        Expand-Archive -Path $zipPath -DestinationPath $extractDir -Force

        $sourceExe = Join-Path $extractDir $binName
        if (-not (Test-Path -LiteralPath $sourceExe)) {
            throw "$binName not found in $asset."
        }

        New-Item -ItemType Directory -Path $installDir -Force | Out-Null
        $targetExe = Join-Path $installDir $binName
        Copy-Item -LiteralPath $sourceExe -Destination $targetExe -Force

        # Use DoNotExpandEnvironmentNames so existing %VAR% entries in PATH stay unexpanded.
        $envKey = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
        try {
            $rawPath = $envKey.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
            $entries = @($rawPath -split ';' | Where-Object { $_ -ne '' })
            $exists = $entries | Where-Object { $_.TrimEnd('\') -ieq $installDir }
            if (-not $exists) {
                $newPath = ($entries + $installDir) -join ';'
                $envKey.SetValue('Path', $newPath, [Microsoft.Win32.RegistryValueKind]::ExpandString)
                Write-Host "Added $installDir to user PATH."

                # Broadcast WM_SETTINGCHANGE so new Explorer-launched terminals pick up PATH.
                if (-not ('FreeLlmRating.Win32' -as [type])) {
                    Add-Type -Namespace FreeLlmRating -Name Win32 -MemberDefinition @'
[DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Auto)]
public static extern IntPtr SendMessageTimeout(
    IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam,
    uint fuFlags, uint uTimeout, out UIntPtr lpdwResult);
'@
                }
                $result = [UIntPtr]::Zero
                [void][FreeLlmRating.Win32]::SendMessageTimeout(
                    [IntPtr]0xffff, 0x001A, [UIntPtr]::Zero, 'Environment',
                    0x0002, 5000, [ref]$result)
            }
        } finally {
            $envKey.Close()
        }

        $sessionEntries = @($env:PATH -split ';' | Where-Object { $_ -ne '' })
        if (-not ($sessionEntries | Where-Object { $_.TrimEnd('\') -ieq $installDir })) {
            $env:PATH = ($sessionEntries + $installDir) -join ';'
        }

        $versionOutput = & $targetExe --version
        Write-Host "Installed $versionOutput to $targetExe"
    } finally {
        if (Test-Path -LiteralPath $tempDir) {
            Remove-Item -LiteralPath $tempDir -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
}
