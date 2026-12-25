select v.id, g.raw from v join (select distinct raw from v) g on g.raw = v.raw where v.id = :id
