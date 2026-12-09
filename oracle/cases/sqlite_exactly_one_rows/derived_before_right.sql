select o.n from people p left join (select count(*) as n from memberships) o on true right join people q on q.id = p.id
