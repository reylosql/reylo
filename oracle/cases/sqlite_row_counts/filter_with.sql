with c as (select sum(id) filter (where id > 1) as s from users) select s from c
