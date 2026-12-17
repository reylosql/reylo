select p.id, jsonb_build_object('v', (select s.* from solo s limit 1), 'title', p.title) as doc from posts p
