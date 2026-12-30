select p.id, q.nick from people p left join people q on q.email = p.nick where q.nick = 'bo'
