select o.id, v.v from ord o join versioned for system_time as of '2100-01-01' v on v.id = o.acct where o.id = :id
