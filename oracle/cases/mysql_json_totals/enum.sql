select p.id, (select json_object('status', p.kind, 'n', count(*)) from comment c where c.author_id = p.id and p.kind = 'active') as doc from person p
