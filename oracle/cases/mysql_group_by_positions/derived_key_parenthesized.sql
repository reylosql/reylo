select d.n from (select p.id, count(*) as n from positions p group by (1)) d where d.id = :id
