select w -> 0 as w0, w -> -1 as wlast, w #>> '{}' as wtext, json_extract_path_text(w, variadic '{}') as wfn, json_extract_path(w, variadic array[]::text[]) as wwhole from vals
