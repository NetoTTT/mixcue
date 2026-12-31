def asset(f): [.assets[] | select(.name | test(f))] | first;
def link(f): asset(f).browser_download_url // .html_url;
def upd(f):
  asset(f) as $a
  | if $a == null or $sums[0][$a.name] == null or $sigs[0][$a.name] == null then null
    else {url: $a.browser_download_url, size: $a.size, sha256: $sums[0][$a.name], signature: $sigs[0][$a.name]}
    end;
{
  windows_installer: "setup\.exe$",
  windows_portable: "portable\.exe$",
  linux_appimage: "\.AppImage$",
  linux_deb: "\.deb$"
} as $kinds
| . as $r
| {
    version: (.tag_name | ltrimstr("v")),
    date: (.published_at | .[0:10]),
    url: .html_url,
    notes: (.body // ""),
    assets: ($kinds | map_values(. as $f | $r | link($f))),
    updates: ($kinds | map_values(. as $f | $r | upd($f)) | with_entries(select(.value != null)))
  }
