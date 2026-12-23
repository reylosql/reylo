select json_object('ok', true, 'k', 'x', 'm', max(id)) as doc, json_arrayagg(case when id = 1 then true end) as some, json_objectagg(kind, true) as held from payment group by kind order by count(*)
