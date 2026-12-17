select (with c as (select * from posts where posts.user_id = u.id) select json_object('id', c.id, 'title', c.title, 'tag', :tag) from c order by c.id limit 1) as o from users u
