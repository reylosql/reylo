update teams set parent = parent from (select 1 as one) o left join members m on m.id = 10 where teams.id = coalesce(m.tenant, 1) returning teams.id
