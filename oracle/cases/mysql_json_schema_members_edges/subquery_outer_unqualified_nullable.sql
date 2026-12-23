select json_object('x', (select json_object('k', doc->'$.kind') from nodoc where nodoc.id = 1)) as v from nodoc n2 left join t on t.id = n2.id
