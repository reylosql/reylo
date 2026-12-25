select owner from tokens where hash = decode(:hash, 'hex')
