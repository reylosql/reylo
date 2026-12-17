select json_object('x', (select json_object('k', t.doc->'$.kind', 'n', n.note) from nodoc n where n.id = 1)) as v from other o left join t on t.id = o.id
