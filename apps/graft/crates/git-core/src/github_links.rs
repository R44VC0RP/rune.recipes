//! Web URLs for GitHub Desktop's links (View on GitHub, Create PR, Compare, Commit, Issue): pure
//! string building, shared by the native GitHub client (`github.rs`) and its browser twin
//! (`github_web.rs`).

/// Build web URLs for GitHub Desktop actions (View on GitHub, Create PR, Compare, Commit, Issue).
pub fn web_repo_url(owner: &str, repo: &str, enterprise_host: Option<&str>) -> String {
    format!("{}/{owner}/{repo}", web_base(enterprise_host))
}

pub fn web_commit_url(owner: &str, repo: &str, sha: &str, enterprise_host: Option<&str>) -> String {
    format!("{}/{owner}/{repo}/commit/{sha}", web_base(enterprise_host))
}

pub fn web_compare_url(
    owner: &str,
    repo: &str,
    branch: &str,
    base: Option<&str>,
    enterprise_host: Option<&str>,
) -> String {
    let base_url = web_base(enterprise_host);
    match base {
        Some(base) if !base.is_empty() => {
            format!("{base_url}/{owner}/{repo}/compare/{base}...{branch}")
        }
        _ => format!("{base_url}/{owner}/{repo}/compare/{branch}"),
    }
}

pub fn web_new_issue_url(owner: &str, repo: &str, enterprise_host: Option<&str>) -> String {
    format!("{}/{owner}/{repo}/issues/new", web_base(enterprise_host))
}

fn web_base(enterprise_host: Option<&str>) -> String {
    match enterprise_host
        .map(str::trim)
        .filter(|host| !host.is_empty())
    {
        Some(host) => format!("https://{}", host.trim_end_matches('/')),
        None => "https://github.com".to_string(),
    }
}
