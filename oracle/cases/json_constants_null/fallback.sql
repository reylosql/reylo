select coalesce((select jsonb_build_object('n', p.id) from payment p where p.id = o.id + 1), jsonb_build_object('n', null)) as next from payment o
