-- Beside another set-returning call, each is NULL in the rows the other goes on for.
select unnest(tags) as tag, unnest(scores) as score from posts
