select team_id in (select id from posts) as a, p.id in (select id from posts) as b, id in (select p.team_id from posts) as c from people p
