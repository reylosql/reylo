select v.id, m.role from v join members m on (m.org, m.person) = (v.fixed, v.bin) where v.id = :id
