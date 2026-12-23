select case when id = 1 then json_object('v', doc->>'$.kind') else json_object(concat('x', id), id) end as discarded, json_object('x', concat('other', id)) as kept from tickets
