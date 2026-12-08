//! A long API reference, made up in the shape of a generated one (headings, tables of parameters, examples, lists),
//! for what showing it and its diff takes.

/// A fictional service's reference: `sections` endpoints, each a heading, a paragraph, a table of 20 parameters, an
/// example and, every other one, notes. Those `keep` turns down are left out; `revised` changes a few words in some.
pub(crate) fn reference(sections: usize, keep: impl Fn(usize) -> bool, revised: bool) -> String {
    let mut s = String::from("# Orchard API reference\n\nEvery call takes a [token](#tokens) and answers JSON.\n\n");
    let types = ["string", "integer", "boolean", "string[]", "object"];
    for i in (0..sections).filter(|i| keep(*i)) {
        let limit = if revised && i % 10 == 4 { 60 } else { 40 };
        s += &format!("## `orchard.grove{i}.list`\n\n");
        s += &format!(
            "Lists the groves of a [tenant](#tenants) a page at a time; `cursor` comes from the last page's `next`. \
             At most {limit} calls a minute.\n\n"
        );
        s += "### Parameters\n\n| Name | Type | Required | Default | Description |\n| --- | --- | --- | --- | --- |\n";
        for k in 0..20 {
            let required = if k % 3 == 0 { "Yes" } else { "No" };
            let default = if k % 3 == 0 { "-".to_string() } else { format!("`{}`", k * 10) };
            let more = " Ignored when `include_deleted` is set, and trimmed to 64 characters.".repeat(k % 3);
            s += &format!(
                "| `grove_{k}_label` | `{}` | {required} | {default} | The grove's label, as [the owner set it](#labels).{more} |\n",
                types[k % types.len()]
            );
        }
        s += "\n### Example\n\n```json\n{\n";
        for k in 0..20 {
            s += &format!("  \"grove_{k}_label\": \"north-{i}-{k}\",\n");
        }
        s += "}\n```\n\n";
        if i % 2 == 0 {
            s += "#### Notes\n\n- Pages hold up to `100` groves.\n- A `cursor` past the end answers an empty page.\n";
            s += "- Deleted groves are left out.\n\n";
        }
    }
    s
}
