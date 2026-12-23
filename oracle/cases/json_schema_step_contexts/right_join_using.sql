select doc -> 'x' -> 0 as x, doc['x'][-1] as y, jsonb_extract_path_text(doc, 'x', '0') as z from ja right join jb using (doc)
