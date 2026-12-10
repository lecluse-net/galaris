FROM mcr.microsoft.com/playwright:v1.65.2-noble
WORKDIR /tests
COPY package*.json ./
RUN npm ci
COPY . .
CMD ["npm", "test"]
