select (select json_agg(json_build_object('id', id, 'self', p.id in (select author_id from posts), 'has', exists (select 1 from posts o where o.editor_id = q.id))) from people q) as l from people p
