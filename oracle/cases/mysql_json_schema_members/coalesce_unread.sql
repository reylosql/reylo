select coalesce(json_object('v', id), json_object('k', doc->>'$.kind')) as o, json_object('x', concat('other', id), 'p', doc->'$.customer.plan') as kept from tickets
