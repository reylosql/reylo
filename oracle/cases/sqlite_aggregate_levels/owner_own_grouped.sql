select json_object('n', max(p.id), 't', min(p.title)) as doc from posts p group by p.user_id
