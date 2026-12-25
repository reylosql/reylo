select json_extract(doc, '$.tags') as doc, doc as whole, ifnull(alt, doc) as either_one, cast(doc as json) as cast_one, (select o.doc from other o where o.id = d.id) as others from docs d
