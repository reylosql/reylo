update tk set kind = 'user' where kind = 'service' returning old.name as o, new.name as n
