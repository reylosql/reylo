select team_id in (select author_id from posts) as a from people where team_id is not null
