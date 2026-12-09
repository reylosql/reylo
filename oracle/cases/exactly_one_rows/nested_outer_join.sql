select o.n from people p left join (people q left join lateral (select count(*) as n from memberships) o on true) on false
