-- The window's subquery aggregates the query around it, so the query returns a row over no rows, whose id is NULL.
select any_value(p.id) as id, json_object('id', any_value(p.id), 'n', count(*) over w) as doc from posts p window w as (order by (select max(p.id) from users u limit 1))
