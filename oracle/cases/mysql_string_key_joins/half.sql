select v.id, m.role from v join members m on m.org = v.fixed where v.id = :id
