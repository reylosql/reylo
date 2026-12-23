select doc->'$.kind' as kind, doc->'$.customer.id' as id, doc->>'$.kind' as kind_text, json_object('c', doc->'$.customer') as o from events
