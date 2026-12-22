update tk set kind = 'service', name = nullif(:n, 'zz') where id = :id returning old.name as o, new.name as n, old.secret as os
