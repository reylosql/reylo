select o.n from people p left join (select count(*) as n from memberships) o on p.id > 0
