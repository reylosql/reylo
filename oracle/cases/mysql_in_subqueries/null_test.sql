select team_id in (select author_id from posts) as a, team_id in (select id from posts where 1 = 0) as b from people
