/** @type {import('tailwindcss').Config} */
module.exports = {
  content: ['./index.html', './src/**/*.{svelte,ts,js}'],
  theme: {
    extend: {
      colors: {
        ez: {
          red: '#D9432B',
          redHover: '#C23720',
          redDark: '#B5321C',
          soft: '#FBE4DC',
          softBorder: '#E56550',
          canvas: '#2B2D30',
          chrome: '#F5F6F8',
          line: '#DCDFE4',
        },
        cream: '#FFF5F1',
      },
    },
  },
  plugins: [],
};
