select v.id, m.role from v join members m on m.org = v.fixed and m.person = :person where v.id = :id
