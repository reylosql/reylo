select json_object('x', (select json_object('k', t.doc->'$.kind'))) as v, (select t.doc->>'$.kind') as k from other o left join t on t.id = o.id
