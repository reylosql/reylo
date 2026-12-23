with picked as (select id, case when id > 1 then json_object('a', big) else json_array(name) end as doc from users)
select json(iif(u.id > 1, json_object('a', u.score), json_array(u.name))) as top,
  json_object('n', json((select case when u.id > 1 then json_object('a', u.id) else json_array(u.email) end))) as of_subquery,
  json_object('n', json((select json_object('a', p.id) from posts p where p.user_id = u.id union all select json_array(u.name) limit 1))) as of_compound,
  json_object('n', json((select doc from picked p where p.id = u.id))) as of_column,
  json_object('n', json((select item from shaped s where s.id = u.id))) as of_view,
  json_object('n', json(case when u.id > 1 then json_object('a', u.id) when u.id = 1 then json_array(u.email) end)) as no_else,
  json_array(json(coalesce((select json_object('one', u.id) where u.id = 1), json_array(json(iif(u.id > 2, json_object('b', 1), json_array())))))) as chained,
  json_object('n', json(lag(json_object('p', u.id), 1, json_array(0)) over (order by u.id))) as of_lag
from users u
