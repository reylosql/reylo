select o.id, s.id as soft from ord o join soft s on s.k = o.acct where o.id = :id
