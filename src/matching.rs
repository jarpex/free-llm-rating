use crate::clients::{ProviderModel, StatsModel};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RankedModel {
    pub provider: String,
    pub id: String,
    pub name: String,
    pub context_length: Option<u64>,
    pub matched_stats_id: Option<String>,
    pub match_method: Option<String>,
    pub match_confidence: Option<f64>,
    pub category_rank: Option<u32>,
    pub rating: Option<f64>,
    pub score: Option<f64>,
    pub general: Option<f64>,
    pub reasoning: Option<f64>,
    pub coding: Option<f64>,
    pub agents: Option<f64>,
    pub param_count: Option<u64>,
}

pub fn normalize_id(raw: &str) -> String {
    let mut s = raw.trim().to_lowercase();
    if let Some(idx) = s.rfind('/') {
        s = s[idx + 1..].to_string();
    }
    for suffix in [":free", "-free", "_free"] {
        if s.ends_with(suffix) {
            s.truncate(s.len() - suffix.len());
        }
    }
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

fn is_numeric_token(token: &str) -> bool {
    !token.is_empty() && token.chars().all(|c| c.is_ascii_digit() || c == '.')
}

fn is_size_token(token: &str) -> bool {
    let t = token.to_ascii_lowercase();
    let numeric = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit() || c == '.');
    if let Some(num) = t.strip_prefix('a').and_then(|s| s.strip_suffix('b')) {
        return numeric(num);
    }
    if let Some(num) = t.strip_suffix('b') {
        return numeric(num);
    }
    for suffix in ["gb", "mb"] {
        if let Some(num) = t.strip_suffix(suffix) {
            return numeric(num);
        }
    }
    false
}

fn trim_zeros(token: &str) -> String {
    let trimmed = token.trim_start_matches('0');
    if trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

fn canonical_token(token: &str) -> String {
    let t = token.to_ascii_lowercase();
    if is_size_token(&t) {
        if let Some(num) = t.strip_prefix('a').and_then(|s| s.strip_suffix('b')) {
            return format!("a{}b", trim_zeros(num));
        }
        if let Some(num) = t.strip_suffix('b') {
            return format!("{}b", trim_zeros(num));
        }
        for suffix in ["gb", "mb"] {
            if let Some(num) = t.strip_suffix(suffix) {
                return format!("{}{}", trim_zeros(num), suffix);
            }
        }
        return t;
    }
    if is_numeric_token(&t) {
        trim_zeros(&t)
    } else {
        t
    }
}

fn split_alnum(token: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut prev_digit: Option<bool> = None;
    for c in token.chars() {
        let digit = c.is_ascii_digit();
        if prev_digit == Some(digit) && !current.is_empty() {
            current.push(c);
        } else {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            current.push(c);
        }
        prev_digit = Some(digit);
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn model_tokens(raw: &str) -> HashSet<String> {
    let normalized = normalize_id(raw);
    let mut tokens = Vec::new();
    for part in normalized.split('-') {
        if part.is_empty() || part == "free" {
            continue;
        }
        if is_size_token(part) {
            tokens.push(canonical_token(part));
        } else {
            for piece in split_alnum(part) {
                let piece = canonical_token(&piece);
                if piece != "free" {
                    tokens.push(piece);
                }
            }
        }
    }
    let mut filtered = Vec::new();
    let mut iter = tokens.into_iter().peekable();
    while let Some(token) = iter.next() {
        if token == "v" && matches!(iter.peek(), Some(next) if is_numeric_token(next)) {
            continue;
        }
        filtered.push(token);
    }
    filtered.into_iter().collect()
}

fn vendor_candidates(id: &str) -> Vec<String> {
    let cleaned = id.trim_start_matches('~');
    let mut parts: Vec<&str> = cleaned.split('/').collect();
    if parts.len() <= 1 {
        return Vec::new();
    }
    parts.pop();
    parts
        .into_iter()
        .map(normalize_id)
        .filter(|part| !part.is_empty())
        .collect()
}

fn organization_compatible(vendors: &[String], organization: Option<&str>) -> bool {
    let Some(org) = organization else {
        return true;
    };
    let org = normalize_id(org);
    if org.is_empty() {
        return true;
    }
    vendors.iter().any(|vendor| {
        if vendor == &org {
            return true;
        }
        let vendor_tokens: HashSet<&str> = vendor.split('-').filter(|t| !t.is_empty()).collect();
        let org_tokens: HashSet<&str> = org.split('-').filter(|t| !t.is_empty()).collect();
        (!vendor_tokens.is_empty() && vendor_tokens.is_subset(&org_tokens))
            || (!org_tokens.is_empty() && org_tokens.is_subset(&vendor_tokens))
            || vendor.contains(&org)
            || org.contains(vendor)
    })
}

/// Structural match: a substantial shared core and only version/date/size
/// extras. Confidence is informational; acceptance is not decided by a score
/// cutoff, so models with a legitimate lower similarity are not rejected.
fn fuzzy_score(pm: &ProviderModel, stats: &StatsModel) -> Option<f64> {
    let vendors = vendor_candidates(&pm.id);
    if !vendors.is_empty() && !organization_compatible(&vendors, stats.organization.as_deref()) {
        return None;
    }
    let provider_tokens = model_tokens(&pm.id);
    let stats_tokens = model_tokens(&stats.id);
    if provider_tokens.is_empty() || stats_tokens.is_empty() {
        return None;
    }
    let core: Vec<&String> = provider_tokens.intersection(&stats_tokens).collect();
    if core.len() < 2 || !core.iter().any(|token| !is_numeric_token(token)) {
        return None;
    }
    let extras: Vec<&String> = provider_tokens
        .symmetric_difference(&stats_tokens)
        .collect();
    if extras.is_empty() {
        return Some(0.95);
    }
    if extras
        .iter()
        .all(|token| is_numeric_token(token) || is_size_token(token))
    {
        Some(0.9)
    } else {
        None
    }
}

fn best_fuzzy<'a>(pm: &ProviderModel, stats: &'a [StatsModel]) -> Option<&'a StatsModel> {
    let mut candidates: Vec<(&StatsModel, f64)> = stats
        .iter()
        .filter_map(|stats| fuzzy_score(pm, stats).map(|score| (stats, score)))
        .collect();
    candidates.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.id.cmp(&b.0.id))
    });
    match candidates.as_slice() {
        [] => None,
        [best] => Some(best.0),
        [first, second, ..] if (first.1 - second.1).abs() <= 1e-9 => None,
        [first, ..] => Some(first.0),
    }
}

pub fn is_free_model(m: &ProviderModel, strict_zero_price: bool) -> bool {
    let id = m.id.to_lowercase();
    let name = m.name.to_lowercase();
    let has_free = [":free", "-free", "_free", " free", "(free)", "free "]
        .iter()
        .any(|indicator| id.contains(indicator) || name.contains(indicator));
    if !has_free {
        return false;
    }
    if strict_zero_price {
        let p_ok = matches!(m.pricing_prompt, Some(p) if p == 0.0);
        let c_ok = matches!(m.pricing_completion, Some(c) if c == 0.0);
        return p_ok && c_ok;
    }
    true
}

fn parse_trailing_param_count(id: &str) -> Option<u64> {
    let token = id
        .rsplit(|c: char| c == '-' || c == '/' || c.is_whitespace())
        .next()?
        .trim();
    let lower = token.to_ascii_lowercase();
    let (num, mult) = if let Some(n) = lower.strip_suffix('b') {
        (n, 1_000_000_000.0)
    } else {
        (lower.strip_suffix('m')?, 1_000_000.0)
    };
    let value: f64 = num.parse().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    Some((value * mult) as u64)
}

pub fn match_and_rank(
    providers: &[ProviderModel],
    stats: &[StatsModel],
    aliases: &HashMap<String, String>,
    category: &str,
    strict_zero_price: bool,
    matched_only: bool,
) -> (Vec<RankedModel>, Vec<RankedModel>) {
    let cat_key = category.to_lowercase();

    let mut sorted_stats: Vec<StatsModel> = stats.to_vec();
    sorted_stats.sort_by(|a, b| a.id.cmp(&b.id));

    let mut exact_map: HashMap<String, &StatsModel> = HashMap::new();
    let mut id_map: HashMap<String, &StatsModel> = HashMap::new();

    for s in &sorted_stats {
        id_map.insert(s.id.clone(), s);
        exact_map.entry(normalize_id(&s.id)).or_insert(s);
        if let Some(slug) = &s.slug {
            exact_map.entry(normalize_id(slug)).or_insert(s);
        }
        exact_map.entry(normalize_id(&s.name)).or_insert(s);
    }

    let mut ranked = Vec::new();
    let mut unranked = Vec::new();

    for pm in providers
        .iter()
        .filter(|m| is_free_model(m, strict_zero_price))
    {
        let norm_id = normalize_id(&pm.id);
        let norm_name = normalize_id(&pm.name);

        let matched: Option<(&StatsModel, &str, f64)> = if let Some(s) = exact_map
            .get(&norm_id)
            .or_else(|| exact_map.get(&norm_name))
        {
            Some((*s, "exact", 1.0))
        } else if let Some(alias_id) = aliases.get(&norm_id) {
            id_map.get(alias_id).map(|s| (*s, "alias", 0.95))
        } else {
            best_fuzzy(pm, stats).map(|s| (s, "token", 0.9))
        };

        let row = if let Some((sm, method, conf)) = matched {
            RankedModel {
                provider: pm.provider.clone(),
                id: pm.id.clone(),
                name: pm.name.clone(),
                context_length: pm.context_length,
                matched_stats_id: Some(sm.id.clone()),
                match_method: Some(method.to_string()),
                match_confidence: Some((conf * 100.0).round() / 100.0),
                category_rank: None,
                rating: None,
                score: sm.top_scores.get(&cat_key).copied(),
                general: None,
                reasoning: None,
                coding: None,
                agents: None,
                param_count: sm
                    .param_count
                    .or_else(|| parse_trailing_param_count(&pm.id)),
            }
        } else {
            RankedModel {
                provider: pm.provider.clone(),
                id: pm.id.clone(),
                name: pm.name.clone(),
                context_length: pm.context_length,
                matched_stats_id: None,
                match_method: None,
                match_confidence: None,
                category_rank: None,
                rating: None,
                score: None,
                general: None,
                reasoning: None,
                coding: None,
                agents: None,
                param_count: parse_trailing_param_count(&pm.id),
            }
        };

        if row.matched_stats_id.is_some() {
            ranked.push(row);
        } else if !matched_only {
            unranked.push(row);
        }
    }

    sort_ranked(&mut ranked);

    unranked.sort_by(|a, b| {
        b.context_length
            .unwrap_or(0)
            .cmp(&a.context_length.unwrap_or(0))
            .then_with(|| a.provider.cmp(&b.provider))
            .then_with(|| a.id.cmp(&b.id))
    });

    (ranked, unranked)
}

pub fn apply_category_ranks(
    ranked: &mut [RankedModel],
    index_map: &HashMap<String, HashMap<String, (u32, f64)>>,
    category: &str,
) {
    let cat_key = category.to_lowercase();
    for row in ranked.iter_mut() {
        let Some(sid) = row.matched_stats_id.as_ref() else {
            continue;
        };
        let Some(cats) = index_map.get(sid) else {
            continue;
        };
        if let Some((rank, rating)) = cats.get(&cat_key) {
            row.category_rank = Some(*rank);
            row.rating = Some(*rating);
        }
        row.general = cats.get("general").map(|(_, c)| *c);
        row.reasoning = cats.get("reasoning").map(|(_, c)| *c);
        row.coding = cats.get("code").map(|(_, c)| *c);
        row.agents = cats.get("agents").map(|(_, c)| *c);
    }
}

pub fn sort_ranked(ranked: &mut [RankedModel]) {
    ranked.sort_by(|a, b| {
        let ra = a.category_rank.unwrap_or(u32::MAX);
        let rb = b.category_rank.unwrap_or(u32::MAX);
        ra.cmp(&rb)
            .then_with(|| {
                b.rating
                    .unwrap_or(f64::NEG_INFINITY)
                    .partial_cmp(&a.rating.unwrap_or(f64::NEG_INFINITY))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| {
                b.score
                    .unwrap_or(f64::NEG_INFINITY)
                    .partial_cmp(&a.score.unwrap_or(f64::NEG_INFINITY))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| {
                b.context_length
                    .unwrap_or(0)
                    .cmp(&a.context_length.unwrap_or(0))
            })
            .then_with(|| a.provider.cmp(&b.provider))
            .then_with(|| a.id.cmp(&b.id))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_normalize_id() {
        assert_eq!(normalize_id("deepseek/deepseek-r1:free"), "deepseek-r1");
        assert_eq!(
            normalize_id("Meta-Llama-3.3-70B-Free"),
            "meta-llama-3-3-70b"
        );
    }

    #[test]
    fn is_free_model_rejects_freedom_word() {
        let model = ProviderModel {
            provider: "test".into(),
            id: "freedom-pro".into(),
            name: "freedom-pro".into(),
            context_length: None,
            pricing_prompt: None,
            pricing_completion: None,
        };
        assert!(!is_free_model(&model, false));
    }

    #[test]
    fn test_match_and_rank_ordering() {
        let providers = vec![
            ProviderModel {
                provider: "openrouter".into(),
                id: "deepseek/deepseek-r1:free".into(),
                name: "DeepSeek R1 (free)".into(),
                context_length: Some(128000),
                pricing_prompt: Some(0.0),
                pricing_completion: Some(0.0),
            },
            ProviderModel {
                provider: "kilo".into(),
                id: "acme/mystery-free".into(),
                name: "Mystery Free".into(),
                context_length: Some(32000),
                pricing_prompt: None,
                pricing_completion: None,
            },
            ProviderModel {
                provider: "openrouter".into(),
                id: "openai/gpt-4o".into(),
                name: "GPT-4o".into(),
                context_length: Some(128000),
                pricing_prompt: Some(0.005),
                pricing_completion: Some(0.015),
            },
        ];
        let mut r1_scores = HashMap::new();
        r1_scores.insert("code".into(), 88.5);
        let stats = vec![StatsModel {
            id: "deepseek-r1".into(),
            name: "DeepSeek R1".into(),
            slug: None,
            organization: None,
            top_scores: r1_scores,
            param_count: None,
        }];
        let (ranked, unranked) =
            match_and_rank(&providers, &stats, &HashMap::new(), "code", false, false);
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].id, "deepseek/deepseek-r1:free");
        assert_eq!(ranked[0].category_rank, None);
        assert_eq!(unranked.len(), 1);
        assert_eq!(unranked[0].id, "acme/mystery-free");
    }

    fn row(id: &str, sid: &str) -> RankedModel {
        RankedModel {
            provider: "openrouter".into(),
            id: id.into(),
            name: id.into(),
            context_length: None,
            matched_stats_id: Some(sid.into()),
            match_method: Some("exact".into()),
            match_confidence: Some(1.0),
            category_rank: None,
            rating: None,
            score: None,
            general: None,
            reasoning: None,
            coding: None,
            agents: None,
            param_count: None,
        }
    }

    #[test]
    fn test_apply_category_ranks() {
        let mut ranked = vec![row("m", "deepseek-r1")];
        let mut cats = HashMap::new();
        cats.insert("general".to_string(), (1, 90.0));
        cats.insert("code".to_string(), (2, 80.0));
        let mut index_map = HashMap::new();
        index_map.insert("deepseek-r1".to_string(), cats);
        apply_category_ranks(&mut ranked, &index_map, "general");
        assert_eq!(ranked[0].category_rank, Some(1));
        assert_eq!(ranked[0].rating, Some(90.0));
        assert_eq!(ranked[0].general, Some(90.0));
        assert_eq!(ranked[0].coding, Some(80.0));
    }

    fn test_provider(id: &str) -> ProviderModel {
        ProviderModel {
            provider: "openrouter".into(),
            id: id.into(),
            name: "Free Test".into(),
            context_length: None,
            pricing_prompt: None,
            pricing_completion: None,
        }
    }

    fn test_stats(id: &str, organization: Option<&str>) -> StatsModel {
        StatsModel {
            id: id.into(),
            name: "Stats Test".into(),
            slug: None,
            organization: organization.map(str::to_string),
            top_scores: HashMap::new(),
            param_count: None,
        }
    }

    fn matched_id(provider_id: &str, stats: &[StatsModel]) -> Option<String> {
        let (ranked, _) = match_and_rank(
            &[test_provider(provider_id)],
            stats,
            &HashMap::new(),
            "general",
            false,
            false,
        );
        ranked.first().and_then(|row| row.matched_stats_id.clone())
    }

    fn test_stats_named(id: &str, name: &str, slug: Option<&str>) -> StatsModel {
        StatsModel {
            id: id.into(),
            name: name.into(),
            slug: slug.map(str::to_string),
            organization: None,
            top_scores: HashMap::new(),
            param_count: None,
        }
    }

    #[test]
    fn test_param_count_propagates_on_match() {
        let stats = vec![StatsModel {
            id: "acme/free".into(),
            name: "Acme Free".into(),
            slug: None,
            organization: None,
            top_scores: HashMap::new(),
            param_count: Some(70_000_000_000),
        }];
        let (ranked, _) = match_and_rank(
            &[test_provider("acme/free")],
            &stats,
            &HashMap::new(),
            "general",
            false,
            false,
        );
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].param_count, Some(70_000_000_000));
    }

    #[test]
    fn test_param_count_fallback_for_unranked_model() {
        let (ranked, unranked) = match_and_rank(
            &[test_provider("acme/mystery-model-70b")],
            &[],
            &HashMap::new(),
            "general",
            false,
            false,
        );
        assert!(ranked.is_empty());
        assert_eq!(unranked.len(), 1);
        assert_eq!(unranked[0].param_count, Some(70_000_000_000));
    }

    #[test]
    fn test_exact_map_priority_id_then_slug_then_name() {
        let stats = vec![
            test_stats_named("alpha", "alpha-name", Some("shared")),
            test_stats_named("shared", "beta", None),
            test_stats_named("gamma", "shared-name", None),
            test_stats_named("shared-name", "delta", None),
        ];
        assert_eq!(matched_id("shared", &stats), Some("alpha".into()));
        assert_eq!(matched_id("shared-name", &stats), Some("gamma".into()));
    }

    #[test]
    fn test_fuzzy_accepts_version_and_size_suffixes() {
        let stats = vec![
            test_stats("flint-1.1", Some("recursive")),
            test_stats("lfm3-1.7b", Some("liquid")),
            test_stats("nemotron-3.5-super-vl-120b-a12b", Some("nvidia")),
            test_stats("nemotron-3.5-lightning-30b-a3b", Some("nvidia")),
            test_stats("gpt-4o", Some("openai")),
        ];
        assert_eq!(
            matched_id("recursive/flint-v1.1", &stats),
            Some("flint-1.1".into())
        );
        assert_eq!(
            matched_id("liquid/lfm-3-1.7b", &stats),
            Some("lfm3-1.7b".into())
        );
        assert_eq!(
            matched_id("nvidia/nemotron-3.5-super-vl", &stats),
            Some("nemotron-3.5-super-vl-120b-a12b".into())
        );
        assert_eq!(
            matched_id("nvidia/nemotron-3.5-lightning", &stats),
            Some("nemotron-3.5-lightning-30b-a3b".into())
        );
        assert_eq!(
            matched_id("openai/gpt-4o-2024-08-06", &stats),
            Some("gpt-4o".into())
        );
    }

    #[test]
    fn test_fuzzy_rejects_variants_unknown_suffixes_and_org_mismatch() {
        let stats = vec![
            test_stats("nemotron-3-nano-30b-a3b", Some("nvidia")),
            test_stats("gemini-2.0-flash", Some("google")),
            test_stats("gemini-2.0-flash-lite", Some("google")),
            test_stats("gpt-4o", Some("openai")),
            test_stats("flint-1.1", Some("recursive")),
            test_stats("glm-5.3", Some("z-ai")),
        ];
        assert_eq!(
            matched_id("nvidia/nemotron-3-nano-omni-30b-a3b-reasoning", &stats),
            None
        );
        let flash_only = vec![test_stats("gemini-2.0-flash", Some("google"))];
        assert_eq!(
            matched_id("google/gemini-2.0-flash-lite", &flash_only),
            None
        );
        let lite_only = vec![test_stats("gemini-2.0-flash-lite", Some("google"))];
        assert_eq!(matched_id("google/gemini-2.0-flash", &lite_only), None);
        assert_eq!(matched_id("openai/gpt-4o-code", &stats), None);
        assert_eq!(matched_id("recursive/flint-latest", &stats), None);
        assert_eq!(matched_id("z-ai/glm-latest", &stats), None);

        let org_mismatch = vec![test_stats("gpt-4o", Some("anthropic"))];
        assert_eq!(matched_id("openai/gpt-4o-1", &org_mismatch), None);
    }

    #[test]
    fn test_fuzzy_used_when_id_is_not_exact() {
        let stats = vec![test_stats("flint-1.1", Some("recursive"))];
        let (ranked, _) = match_and_rank(
            &[test_provider("recursive/flint-v1.1")],
            &stats,
            &HashMap::new(),
            "general",
            false,
            false,
        );
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].match_method.as_deref(), Some("token"));
    }

    #[test]
    fn test_strict_zero_price_requires_explicit_zero() {
        let mut model = ProviderModel {
            provider: "openrouter".into(),
            id: "acme/free".into(),
            name: "Acme Free".into(),
            context_length: None,
            pricing_prompt: None,
            pricing_completion: None,
        };
        assert!(!is_free_model(&model, true));
        model.pricing_prompt = Some(0.0);
        model.pricing_completion = Some(0.0);
        assert!(is_free_model(&model, true));
        model.pricing_completion = Some(0.01);
        assert!(!is_free_model(&model, true));
    }
}
