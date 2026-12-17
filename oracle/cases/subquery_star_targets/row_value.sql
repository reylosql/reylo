select jsonb_build_object('p', (select to_jsonb(p.*) from posts p where p.id = 1)) as doc, array_to_json(array(select p from posts p)) as ps
