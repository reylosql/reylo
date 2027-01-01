update orders set details = :details where id = :id and json_extract(:details, '$.status') = 'open'
