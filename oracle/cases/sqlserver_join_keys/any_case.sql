select O.ID, a.Owner_Id from Ord o join Account A on a.ID = O.Acct where o.Id = :id
