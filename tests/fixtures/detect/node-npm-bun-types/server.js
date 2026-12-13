const app = require('express')();
app.get('/', (_, res) => res.send('ok'));
app.listen(process.env.PORT || 3000);
