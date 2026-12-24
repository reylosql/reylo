select coalesce((select json_object('n', p.id) from payment p where p.id = o.id + 1), json_object('n', 0)) as next from payment o
