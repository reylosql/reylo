select team_id in (select author_id from posts) as a, team_id in (select id from posts where false) as b from people
