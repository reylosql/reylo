update customers set credit -= credit / (1 + :tax) output inserted.credit
