select d.id from (select p.*, 1 as fixed from positions p group by 2) d
