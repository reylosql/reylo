select raw #> '{a,b}' as path, raw #>> '{a,b}' as path_text, raw -> 'a' -> 'b' as arrows, raw -> 'a' ->> 'b' as arrows_text, doc #> '{a,b}' as binary_path from docs
