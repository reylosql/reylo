merge into orders o using plain p on p.id = o.id when matched then update set details = :details when not matched then insert (details) values (:details)
