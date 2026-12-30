select p.id, (select json_build_object('at', deleted_at, 'status', status, 'n', count(*)) from comment c where c.created_at = deleted_at and status = 'gone') as doc from person p
