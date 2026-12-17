select json_object('x', (select json_object('y', (select json_object('k', t.doc->'$.kind', 'm', o.doc->'$.kind'))) from nodoc n where n.id = 1)) as v from other o left join t on t.id = o.id
