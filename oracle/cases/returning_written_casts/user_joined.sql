update t set note = row(1)::boxed || row(2)::boxed returning note
