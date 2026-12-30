select team_id in (select author_id from posts) as a, count(*) from people group by team_id
