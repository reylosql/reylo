with picked as (select 1 as n) select o.id, a.owner_id from ord o join account a on a.id = o.acct where o.id = :id
