select p.id, (select json_object('w', json_arrayagg(p.kind) over (), 'n', count(*)) from comment c where c.author_id = p.id and p.kind = 'active') as doc from person p
