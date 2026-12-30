select any_value(d.doc) as doc, json_extract(d.doc, '$.id') as id from (select json_object('id', id) as doc from posts) d group by d.doc
