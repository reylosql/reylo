select doc->'$.nul' as j, doc->>'$.nul' as u, json_object('j', doc->'$.nul', 'u', doc->>'$.nul') as o, json_array(doc->'$.nul') as a from t
