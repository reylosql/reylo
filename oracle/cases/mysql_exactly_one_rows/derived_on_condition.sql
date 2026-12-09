select o.n from people p left join (select count(*) as n from memberships) o on o.n > 0
