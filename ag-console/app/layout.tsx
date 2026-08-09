import "@copilotkit/react-ui/styles.css";
import "./globals.css";

export const metadata = {
  title: "MAS Agent Console",
  description: "MAS 智能体调试控制台",
};

export default function RootLayout({
  children,
}: {
  children: React.ReactNode;
}) {
  return (
    <html lang="zh-CN">
      <body>{children}</body>
    </html>
  );
}
