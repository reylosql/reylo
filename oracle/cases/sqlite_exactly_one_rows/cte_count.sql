with c as (select count(*) as n from memberships) select c.n from people p left join c on 1
