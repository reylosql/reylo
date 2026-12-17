select (select json_object('n', count(*), 'xs', json_arrayagg((select count(*) from posts p where p.user_id = u.id)) over ()) from empty_posts u where u.id = 99) as doc
