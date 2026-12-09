select o.n from people p left join (select count(*) as n from memberships limit 0) o on true
