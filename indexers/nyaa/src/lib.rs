use rss_indexer_common::*;
use scryer_plugin_pdk::*;

const PROVIDER_ID: &str = "nyaa";
const DEFAULT_ADDITIONAL_PARAMS: &str = "&cats=1_0&filter=1";
const DEFAULT_USER_AGENT: &str = "Scryer Nyaa Indexer/0.1";

/// Upper bound on how many titles (the query plus aliases) are searched.
///
/// Every title yields up to three terms, and every term is a separate
/// rate-limited HTTP request to a single public site. A series carrying a
/// large alias list — 29 is not unusual for donghua, which accumulate
/// romanised, Han, Cyrillic and Thai names — would otherwise fan out to
/// dozens of requests per search and exhaust the host's search timeout
/// before any of them returned.
const MAX_SEARCH_TITLES: usize = 4;

fn build_descriptor() -> PluginDescriptor {
    build_indexer_descriptor(DescriptorSpec {
        id: "nyaa",
        name: "Nyaa Indexer",
        version: env!("CARGO_PKG_VERSION"),
        provider_type: "nyaa",
        provider_aliases: vec![],
        source_kind: IndexerSourceKind::Torrent,
        protocols: vec![IndexerProtocol::Torrent],
        search: true,
        rss: true,
        supported_ids: no_supported_ids(),
        supported_external_ids: vec![],
        supported_query_facets: vec!["movie".to_string(), "anime".to_string()],
        feed_modes: vec![
            IndexerFeedMode::Recent,
            IndexerFeedMode::Rss,
            IndexerFeedMode::AutomaticSearch,
            IndexerFeedMode::InteractiveSearch,
        ],
        search_inputs: vec![
            IndexerSearchInput::TextQuery,
            IndexerSearchInput::Season,
            IndexerSearchInput::Episode,
            IndexerSearchInput::AbsoluteEpisode,
            IndexerSearchInput::Limit,
        ],
        config_fields: config_fields(),
        rate_limit_seconds: Some(2),
        page_size: Some(200),
        torrent: Some(IndexerTorrentCapabilities {
            reports_seeders: true,
            reports_peers: true,
            reports_info_hash: true,
            reports_magnet_uri: true,
            supports_private_tracker_flags: false,
            ..IndexerTorrentCapabilities::default()
        }),
    })
}

async fn search(req: SearchRequest) -> FnResult<SearchResponse> {
    let base_url = required_config("base_url")?;
    let additional_params =
        config_value("additional_params").unwrap_or_else(|| DEFAULT_ADDITIONAL_PARAMS.to_string());
    let anime_standard_format_search = config_bool("anime_standard_format_search");
    let urls = nyaa_urls(
        &base_url,
        &additional_params,
        &req,
        anime_standard_format_search,
    );
    let http_config = RssHttpConfig::from_host(PROVIDER_ID, DEFAULT_USER_AGENT, 1, 2_000);
    let mut options = RssParseOptions::torrent(PROVIDER_ID);
    options.use_guid_info_url = true;
    options.size_element_name = Some("size");
    options.info_hash_element_name = Some("infoHash");
    options.peers_element_name = Some("leechers");
    options.leechers_element_name = Some("leechers");
    options.seeds_element_name = Some("seeders");
    options.calculate_peers_as_sum = true;

    let response = execute_rss_urls(PROVIDER_ID, &urls, &http_config, &req, options).await?;
    Ok(response)
}

fn config_fields() -> Vec<ConfigFieldDef> {
    let mut fields = vec![
        connection_field(
            "base_url",
            "Website URL",
            true,
            None,
            Some("Nyaa website URL, for example https://nyaa.si"),
        ),
        field(
            "anime_standard_format_search",
            "Anime Standard Format Search",
            ConfigFieldType::Bool,
            false,
            Some("false"),
            Some("Include SxxExx and season-pack search variants"),
        ),
        field(
            "additional_params",
            "Additional Parameters",
            ConfigFieldType::String,
            false,
            Some(DEFAULT_ADDITIONAL_PARAMS),
            Some("Extra query parameters appended to the Nyaa RSS request"),
        ),
        field(
            "minimum_seeders",
            "Minimum Seeders",
            ConfigFieldType::Number,
            false,
            Some("1"),
            Some("Minimum seeders preference for host-side release decisions"),
        ),
    ];
    fields.extend(http_config_fields(DEFAULT_USER_AGENT));
    fields
}

fn nyaa_urls(
    base_url: &str,
    additional_params: &str,
    req: &SearchRequest,
    anime_standard_format_search: bool,
) -> Vec<String> {
    let base = format!(
        "{}/?page=rss{}",
        base_url.trim().trim_end_matches('/'),
        normalize_additional_params(additional_params)
    );
    let terms = nyaa_terms(req, anime_standard_format_search);
    if terms.is_empty() {
        return vec![base];
    }

    terms
        .into_iter()
        .map(|term| format!("{base}&term={term}"))
        .collect()
}

fn nyaa_terms(req: &SearchRequest, anime_standard_format_search: bool) -> Vec<String> {
    let mut terms = Vec::new();
    for title in search_titles(req) {
        let prepared = prepare_query(&title);
        if prepared.is_empty() {
            continue;
        }

        if let Some(absolute_episode) = req.absolute_episode.filter(|episode| *episode > 0) {
            terms.push(format!("{prepared}+{absolute_episode}"));
            if absolute_episode < 10 {
                terms.push(format!("{prepared}+{absolute_episode:02}"));
            }
        }

        if anime_standard_format_search {
            match (req.season, req.episode) {
                (Some(season), Some(episode)) if season > 0 && episode > 0 => {
                    terms.push(format!("{prepared}+s{season:02}e{episode:02}"));
                }
                (Some(season), None) if season > 0 => {
                    terms.push(format!("{prepared}+s{season:02}"));
                }
                _ => {}
            }
        }

        if terms.is_empty() {
            terms.push(prepared);
        }
    }

    dedupe(terms)
}

/// Join `additional_params` onto `?page=rss` with exactly one `&`.
///
/// The separator is supplied here rather than assumed to be part of the
/// configured value. Concatenating the raw value produced `?page=rsscats=1_0`
/// whenever the leading `&` was absent, which Nyaa answers with the HTML
/// page instead of the RSS feed — the parser then finds no items and the
/// search reports every strategy as failed. Leading `&` or `?` are accepted
/// and normalised so an existing configuration keeps working.
fn normalize_additional_params(additional_params: &str) -> String {
    let trimmed = additional_params
        .trim()
        .trim_start_matches(['&', '?'])
        .trim_end_matches('&');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("&{trimmed}")
    }
}

fn search_titles(req: &SearchRequest) -> Vec<String> {
    let mut titles = Vec::new();
    if !req.query.trim().is_empty() {
        titles.push(req.query.trim().to_string());
    }
    for alias in &req.tagged_aliases {
        if !alias.name.trim().is_empty() {
            titles.push(alias.name.trim().to_string());
        }
    }
    // The query is pushed first, so truncating keeps it and drops only the
    // least-specific aliases. See MAX_SEARCH_TITLES.
    let mut titles = dedupe(titles);
    titles.truncate(MAX_SEARCH_TITLES);
    titles
}

fn prepare_query(query: &str) -> String {
    query.trim().replace(' ', "+")
}

scryer_indexer_component_main!(descriptor = build_descriptor, search = search,);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptor_is_id_free_and_movie_anime_text_capable_for_scryer_dispatch() {
        let descriptor = build_descriptor();
        assert_eq!(descriptor.sdk_version, SDK_VERSION);
        assert_eq!(descriptor.sdk_constraint, current_sdk_constraint());

        let ProviderDescriptor::Indexer(indexer) = descriptor.provider else {
            panic!("expected indexer descriptor");
        };

        assert!(indexer.capabilities.supported_ids.is_empty());
        assert!(indexer.capabilities.supported_external_ids.is_empty());
        assert_eq!(indexer.capabilities.query_param.as_deref(), Some("q"));
        assert_eq!(
            indexer.capabilities.supported_query_facets,
            vec!["movie".to_string(), "anime".to_string()]
        );
        assert!(
            indexer
                .capabilities
                .search_inputs
                .contains(&IndexerSearchInput::TextQuery)
        );
    }

    #[test]
    fn movie_freetext_search_uses_nyaa_term_query() {
        let req = SearchRequest {
            query: "JUJUTSU KAISEN 0".to_string(),
            facet: Some("movie".to_string()),
            ..SearchRequest::default()
        };

        let urls = nyaa_urls("https://nyaa.si/", DEFAULT_ADDITIONAL_PARAMS, &req, false);

        assert_eq!(
            urls,
            vec!["https://nyaa.si/?page=rss&cats=1_0&filter=1&term=JUJUTSU+KAISEN+0"]
        );
    }

    #[test]
    fn anime_absolute_episode_search_matches_sonarr_terms() {
        let req = SearchRequest {
            query: "Naruto Shippuuden".to_string(),
            absolute_episode: Some(9),
            ..SearchRequest::default()
        };

        let urls = nyaa_urls("https://nyaa.si", DEFAULT_ADDITIONAL_PARAMS, &req, false);

        assert_eq!(
            urls,
            vec![
                "https://nyaa.si/?page=rss&cats=1_0&filter=1&term=Naruto+Shippuuden+9",
                "https://nyaa.si/?page=rss&cats=1_0&filter=1&term=Naruto+Shippuuden+09",
            ]
        );
    }

    #[test]
    fn anime_standard_format_search_adds_season_episode_term() {
        let req = SearchRequest {
            query: "Naruto Shippuuden".to_string(),
            absolute_episode: Some(9),
            season: Some(1),
            episode: Some(9),
            ..SearchRequest::default()
        };

        let urls = nyaa_urls("https://nyaa.si", DEFAULT_ADDITIONAL_PARAMS, &req, true);

        assert_eq!(
            urls,
            vec![
                "https://nyaa.si/?page=rss&cats=1_0&filter=1&term=Naruto+Shippuuden+9",
                "https://nyaa.si/?page=rss&cats=1_0&filter=1&term=Naruto+Shippuuden+09",
                "https://nyaa.si/?page=rss&cats=1_0&filter=1&term=Naruto+Shippuuden+s01e09",
            ]
        );
    }

    #[test]
    fn additional_params_are_joined_with_exactly_one_separator() {
        // Nyaa answers "?page=rsscats=1_0" with the HTML page rather than the
        // RSS feed, so a dropped "&" silently yields zero parsed items.
        assert_eq!(normalize_additional_params("cats=1_0"), "&cats=1_0");
        assert_eq!(normalize_additional_params("&cats=1_0"), "&cats=1_0");
        assert_eq!(normalize_additional_params("&&cats=1_0"), "&cats=1_0");
        assert_eq!(normalize_additional_params("?cats=1_0"), "&cats=1_0");
        assert_eq!(normalize_additional_params("  &cats=1_0  "), "&cats=1_0");
        assert_eq!(normalize_additional_params(""), "");
        assert_eq!(normalize_additional_params("&"), "");
    }

    #[test]
    fn url_stays_well_formed_when_params_omit_the_leading_separator() {
        let req = SearchRequest {
            query: "Renegade Immortal".to_string(),
            absolute_episode: Some(135),
            ..SearchRequest::default()
        };

        let urls = nyaa_urls("https://nyaa.si", "cats=1_0&filter=1", &req, false);

        assert_eq!(
            urls,
            vec!["https://nyaa.si/?page=rss&cats=1_0&filter=1&term=Renegade+Immortal+135"]
        );
    }

    #[test]
    fn search_titles_are_capped_so_a_long_alias_list_cannot_flood_nyaa() {
        // Donghua routinely carry dozens of aliases across several scripts.
        // Each surviving title becomes its own rate-limited request, so the
        // list is bounded and the caller's own query is kept.
        let mut req = SearchRequest {
            query: "Renegade Immortal".to_string(),
            absolute_episode: Some(135),
            ..SearchRequest::default()
        };
        req.tagged_aliases = (0..40)
            .map(|i| sdk::TaggedAlias {
                name: format!("alias {i}"),
                language: String::new(),
            })
            .collect();

        let titles = search_titles(&req);

        assert_eq!(titles.len(), MAX_SEARCH_TITLES);
        assert_eq!(titles[0], "Renegade Immortal");
        assert_eq!(
            nyaa_urls("https://nyaa.si", DEFAULT_ADDITIONAL_PARAMS, &req, false).len(),
            MAX_SEARCH_TITLES
        );
    }

    #[test]
    fn anime_standard_format_search_adds_season_pack_term() {
        let req = SearchRequest {
            query: "Naruto Shippuuden".to_string(),
            season: Some(3),
            ..SearchRequest::default()
        };

        let urls = nyaa_urls("https://nyaa.si", DEFAULT_ADDITIONAL_PARAMS, &req, true);

        assert_eq!(
            urls,
            vec!["https://nyaa.si/?page=rss&cats=1_0&filter=1&term=Naruto+Shippuuden+s03"]
        );
    }
}
