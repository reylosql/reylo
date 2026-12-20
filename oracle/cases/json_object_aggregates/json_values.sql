select jsonb_object_agg(tag, doc) as docs, json_object_agg(id, doc -> 'a') as firsts from items
