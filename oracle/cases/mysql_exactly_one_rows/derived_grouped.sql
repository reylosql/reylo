select o.n from people p left join (select count(*) as n from memberships group by person_id) o on true
