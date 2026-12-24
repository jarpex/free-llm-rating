# free-llm-rating

Shows a list of free LLM models from **Kilo AI** and **OpenRouter**, sorted by **LLM Stats** ratings (rank, overall score, Reason, Coding, Agent).

```text
$ free-llm-rating top -n 10
=== Ranked (10) ===
┌────────────┬────────────────────────────────────────┬─────────┬────────┬──────┬───────────┬────────┬────────┬───────┬──────────────┐
│ Provider   ┆ Model ID                               ┆ Ctx     ┆ Params ┆ Rank ┆ LLM Stats ┆ Reason ┆ Coding ┆ Agent ┆ Match        │
╞════════════╪════════════════════════════════════════╪═════════╪════════╪══════╪═══════════╪════════╪════════╪═══════╪══════════════╡
│ openrouter ┆ z-ai/glm-5.3:free                      ┆ 1048576 ┆ 753.0B ┆ 32   ┆ 47.6      ┆ 48.1   ┆ 33.8   ┆ 32.7  ┆ exact (1.00) │
│ kilo       ┆ upstage/solar-mini-4-5-free            ┆ 524288  ┆ 34.0B  ┆ 94   ┆ 40.0      ┆ 39.5   ┆ 23.5   ┆ 25.5  ┆ exact (1.00) │
│ kilo       ┆ prime-intellect/intellect-4:free       ┆ 1048576 ┆ 284.0B ┆ 103  ┆ 39.1      ┆ 40.5   ┆ 19.7   ┆ 26.4  ┆ exact (1.00) │
│ openrouter ┆ prime-intellect/intellect-4:free       ┆ 1048576 ┆ 284.0B ┆ 103  ┆ 39.1      ┆ 40.5   ┆ 19.7   ┆ 26.4  ┆ exact (1.00) │
│ kilo       ┆ recursive/flint-v1.1:free              ┆ 262144  ┆ 39.8B  ┆ 117  ┆ 37.0      ┆ 37.2   ┆ 27.4   ┆ 19.9  ┆ token (0.90) │
│ openrouter ┆ recursive/flint-v1.1:free              ┆ 262144  ┆ 39.8B  ┆ 117  ┆ 37.0      ┆ 37.2   ┆ 27.4   ┆ 19.9  ┆ token (0.90) │
│ kilo       ┆ nvidia/nemotron-3-ultra-550b-a55b:free ┆ 1000000 ┆ 550.0B ┆ 142  ┆ 34.7      ┆ 34.4   ┆ 17.8   ┆ 9.6   ┆ exact (1.00) │
│ openrouter ┆ nvidia/nemotron-3-ultra-550b-a55b:free ┆ 1000000 ┆ 550.0B ┆ 142  ┆ 34.7      ┆ 34.4   ┆ 17.8   ┆ 9.6   ┆ exact (1.00) │
│ kilo       ┆ nvidia/nemotron-3.5-super-vl:free      ┆ 1000000 ┆ 120.0B ┆ 156  ┆ 33.2      ┆ 34.6   ┆ 18.7   ┆ 13.7  ┆ token (0.90) │
│ openrouter ┆ nvidia/nemotron-3.5-super-vl:free      ┆ 1000000 ┆ 120.0B ┆ 156  ┆ 33.2      ┆ 34.6   ┆ 18.7   ┆ 13.7  ┆ token (0.90) │
└────────────┴────────────────────────────────────────┴─────────┴────────┴──────┴───────────┴────────┴────────┴───────┴──────────────┘

Data by LLM Stats
```

<sub>*(Sample output from an earlier run; actual free models and rankings change over time.)*</sub>

---

## Step 1. Install

### Homebrew (macOS / Linux)

```bash
brew install jarpex/formulae/free-llm-rating
```

### Windows (PowerShell)

```powershell
irm https://raw.githubusercontent.com/jarpex/free-llm-rating/main/scripts/install.ps1 | iex
```

Installs to `%LOCALAPPDATA%\Programs\free-llm-rating` and adds it to your user `PATH`. Optional env vars: `FREE_LLM_RATING_VERSION`, `FREE_LLM_RATING_INSTALL_DIR`.

### Prebuilt binaries

Download an archive for your platform from [GitHub Releases](https://github.com/jarpex/free-llm-rating/releases) and place the binary on your `PATH`.

### From source (Rust)

Install **Rust** (includes `cargo`): https://rustup.rs/

Check that it works in your terminal:

```bash
cargo --version
```

---

## Step 2. Get an LLM Stats API key

Sign up at https://llm-stats.com and create an API key.

*(Keys for `kilo` and `openrouter` are optional — their model lists usually work without a key.)*

---

## Step 3. Save your keys (one time)

Run inside the project folder:

```bash
cargo run -- auth set llm-stats
```

Paste your key and press **Enter** (characters are hidden while typing — that is normal).

If you want, add the other keys the same way:

```bash
cargo run -- auth set kilo
cargo run -- auth set openrouter
```

Check that they are saved:

```bash
cargo run -- auth status
```

*(Keys are stored in your OS keychain: Windows Credential Manager / macOS Keychain / Linux Secret Service.)*

---

## Step 4. View free models

```bash
cargo run -- list
```

The first run downloads data and caches it locally. Next runs are instant.

Show only the top 10 models:

```bash
cargo run -- top -n 10
```

---

## Useful commands

| What you want | Command |
|---|---|
| Refresh data from APIs | `cargo run -- list --refresh` |
| Only OpenRouter or Kilo | `cargo run -- list --provider openrouter` |
| Sort by coding / reasoning / agents | `cargo run -- list --category code` (or `reasoning`, `agents`) |
| Output as JSON or CSV | `cargo run -- list --format json` (or `csv`) |
| Check LLM Stats API quota | `cargo run -- quota` |
| Delete a saved key | `cargo run -- auth delete llm-stats` |

---

## Quick notes

- **Why does it print `Data by LLM Stats`?** Required attribution for the free API plan.
- **Skip `cargo run --`?** After building, run `target/debug/free-llm-rating list` directly (or build release with `cargo build --release` and run `target/release/free-llm-rating list`).
- **One-time key without saving?** Set env vars `FREE_LLM_RATING_STATS_KEY`, `FREE_LLM_RATING_KILO_KEY`, `FREE_LLM_RATING_OPENROUTER_KEY`.

---

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Success |
| 2 | Missing or invalid config, missing API key, or CLI usage error |
| 3 | I/O or HTTP/network error |
| 4 | LLM Stats quota exceeded |

---

## Configuration

`config.toml` is read from the platform config directory:

| OS | Path |
|---|---|
| Linux | `$XDG_CONFIG_HOME/free-llm-rating/config.toml` (default `~/.config/free-llm-rating/config.toml`) |
| macOS | `~/Library/Application Support/free-llm-rating/config.toml` |
| Windows | `%APPDATA%\free-llm-rating\config\config.toml` |

| Key | Default | Meaning |
|---|---|---|
| `kilo_models_url` | `https://ai-gateway.kilo.ai/api/v1/models` | Kilo model catalog URL |
| `openrouter_models_url` | `https://openrouter.ai/api/v1/models` | OpenRouter model catalog URL |
| `llm_stats_base_url` | `https://api.llm-stats.com/stats/v1` | LLM Stats API base URL |
| `default_category` | `general` | Default ranking category |
| `catalog_ttl_hours` | `6` | TTL for cached provider catalogs |
| `stats_ttl_hours` | `720` | TTL for cached LLM Stats data |
| `index_ttl_hours` | `720` | TTL for cached model indexes |
| `include_attribution` | `true` | Include the LLM Stats attribution in output |

API keys are not stored in `config.toml`. Use `free-llm-rating auth set`, the `FREE_LLM_RATING_*_KEY` environment variables, or the encrypted `secrets.enc` file (with `FREE_LLM_RATING_SECRETS_PASSPHRASE` in headless environments).

---

## Known limitations

- Linux keyring access requires a running Secret Service via D-Bus (for example GNOME Keyring or KWallet). Headless servers may not have one.
- In headless environments without a keyring, set `FREE_LLM_RATING_SECRETS_PASSPHRASE` and use the encrypted `secrets.enc` file (or `free-llm-rating auth set` with a passphrase) for keys.
