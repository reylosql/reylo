select p.id, (select json_build_object('status', p.status, 'n', count(*)) from comment c where c.author_id = p.id and p.status = 'active') as doc from person p
