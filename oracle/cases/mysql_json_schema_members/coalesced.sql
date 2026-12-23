select coalesce((select json_object('k', e.doc->'$.kind') from events e where e.id = t.id and e.id > 2), json_object('p', t.doc->>'$.customer.plan')) as o from tickets t
