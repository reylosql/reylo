select (select json_object('k', doc->'$.kind') from plain where plain.id = tickets.id limit 1) as o from tickets
