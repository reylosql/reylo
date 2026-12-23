select doc->>'$.kind' as kind, json_object('k', doc->'$.kind', 'c', doc->'$.customer') as o, count(*) as n from tickets where id > :min
