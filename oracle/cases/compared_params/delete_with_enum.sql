with gone as (delete from tickets where status = :s returning id) select id from gone
