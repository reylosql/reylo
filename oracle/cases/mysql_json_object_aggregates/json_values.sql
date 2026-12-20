select json_objectagg(id, doc) as docs, json_objectagg(concat('a', id), doc -> '$.a') as firsts from items
