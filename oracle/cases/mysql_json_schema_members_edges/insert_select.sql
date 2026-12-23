insert into other (id, doc, note) select id + 100, doc->'$.sub', doc->>'$.kind' from t
