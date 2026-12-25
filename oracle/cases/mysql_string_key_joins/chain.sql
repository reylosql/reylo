select m.role, k.id as k, v.id from v join members m on m.org = v.fixed and m.person = v.ci join k on k.ci = m.person where v.id = :id
