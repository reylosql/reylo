select p.id, x.id in (select author_id from posts) as a, p.id in (select o.author_id from people q left join posts o on o.author_id = q.id) as b from people p left join people x on x.id = p.id + 1
