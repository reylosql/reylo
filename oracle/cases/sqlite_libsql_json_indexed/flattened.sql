select json_object('d', case when sid > 1 then json_object('a', sid) else json_array(name) end) as subquery,
  (select json_object('d', case when vid > 1 then json_object('a', vid) else json_array(name) end) from renamed where vid = s.sid and json_object('a', vid) > '{') as view,
  (with c as (select id as cid, name from users) select json_object('d', case when cid > 1 then json_object('a', cid) else json_array(name) end) from c where cid = s.sid and json_object('a', cid) > '{') as cte
from (select id as sid, name from users indexed by users_a) s
