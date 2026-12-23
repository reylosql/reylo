select json_extract(doc, '$.kind') as kind, JSON_EXTRACT(doc, '$.customer.id') as id from tickets t where t.id = :id
