-- The renamed_left_join statement as a WITH query the top statement reads, settled as a statement of its own.
with w as (select c.name from posts q left join users s on false cross join lateral (select name from users u (a, b)) c) select w.name from w
