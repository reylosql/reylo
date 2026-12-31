select u.id, (select json_arrayagg(json_object('post', p.id, 'label', a.label)) from posts p left join labels a on a.id = p.id + 1 where p.user_id = u.id) as docs from users u
