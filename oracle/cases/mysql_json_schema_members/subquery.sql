select json_object('own', (select json_object('k', p.doc->'$.kind', 'outer', t.doc->>'$.kind') from plain p where p.id = t.id limit 1)) as o from tickets t
