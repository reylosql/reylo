select d.doc, json_object('of', d.doc) as nested from (select json_object('d', from_days(id)) as doc from posts) d
