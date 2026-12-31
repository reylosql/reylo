update orders set details = :details where id = :id and details <> cast(:details as json)
