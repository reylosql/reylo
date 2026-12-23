select doc->>'$.kind' as kind, json_object('c', doc->'$.customer', 'n', count(*)) as o from tickets group by team
