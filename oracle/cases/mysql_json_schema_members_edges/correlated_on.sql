select json_object('x', (select json_object('k', t2.doc->'$.kind') from nodoc n left join t t2 on t2.id = o.id where n.id = 1)) as v from other o
