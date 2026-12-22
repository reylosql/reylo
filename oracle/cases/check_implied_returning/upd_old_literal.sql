update tk set kind = 'service', name = 'n', secret = 's' where kind = 'user' returning old.name as o, old.secret as os, old.kind as ok
