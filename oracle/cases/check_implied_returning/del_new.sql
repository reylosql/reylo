delete from tk where kind = 'service' returning new.name as n, old.name as o
