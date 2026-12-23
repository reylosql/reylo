select case when id = 1 then json_object('v', doc->>'$.kind') else json_object(concat('x', id), id) end as discarded, json_object('x', doc->>'$.customer.plan', 'n', id) as kept from tickets
