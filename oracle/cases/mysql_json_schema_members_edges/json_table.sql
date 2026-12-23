select json_object('k', t.doc->'$.kind', 'j', jt.kk) as o, t.doc->>'$.kind' as k from t, json_table(t.doc, '$' columns (kk text path '$.kind')) jt
