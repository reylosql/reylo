select v.id, u.ci from v join (select ci from v union select bin from k) u on u.ci = v.ci where v.id = :id
