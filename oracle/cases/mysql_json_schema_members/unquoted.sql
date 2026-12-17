select doc->>'$.kind' as kind, json_unquote(json_extract(doc, '$.customer.plan')) as plan, json_unquote(doc->'$.kind') as again, doc->>'$.words' as words from tickets
