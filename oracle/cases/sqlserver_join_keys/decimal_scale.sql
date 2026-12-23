select o.id, p.id as price from ord o join prices p on p.k = o.d where o.id = :id
