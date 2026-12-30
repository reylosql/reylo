select json_agg(s) as people from (select u.id, u.name, json_agg(o) as orders from users u left join orders o on o.user_id = u.id group by u.id) s
