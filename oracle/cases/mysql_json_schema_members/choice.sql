select case when id = 1 then json_object('v', doc->>'$.kind', 'c', doc->'$.customer.plan') else json_object('w', doc->'$.visible') end as o, json_object('x', doc->>'$.kind') as kept from tickets
