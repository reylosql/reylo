select d.id from (select p.*, p.label as l from positions p group by 2) d where d.label = :label
