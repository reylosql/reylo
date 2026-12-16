select d.label from (select p.id as k, p.* from positions p group by 1) d where d.k = :k
