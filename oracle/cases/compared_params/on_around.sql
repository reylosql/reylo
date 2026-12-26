select l.id from logs l where exists (select 1 from marks m join (select 1 as one) g on g.one = m.id and status = :s join payments p on p.id = g.one)
